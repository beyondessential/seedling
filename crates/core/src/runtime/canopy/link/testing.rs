//! Stand-ins for Canopy, for tests that need the link to reach something.

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use bestool_canopy::{CanopyRequest, CanopyResponse, Error, bytes::Bytes};
use parking_lot::Mutex;
use secrecy::SecretString;

use super::{CanopyError, Connector, Upstream};
use crate::runtime::canopy::{enrolment::Enroller, registration::Registration};

/// A registration with a real P-256 device key, as Canopy would issue.
pub fn registration(server_id: &str) -> Registration {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    Registration {
        server_id: server_id.to_owned(),
        device_id: format!("device-of-{server_id}"),
        api_url: "https://canopy.invalid/".to_owned(),
        device_key: SecretString::new(key.serialize_pem().into()),
    }
}

/// What the fake Canopy answers a request with, by its path: a status and a
/// body, or a failure to answer at all.
pub type Answer = Arc<dyn Fn(&str) -> Result<(u16, Vec<u8>), String> + Send + Sync>;

/// A connector whose transport answers as `answer` says, recording each
/// request's path, and holding each request until released when `held`.
pub struct FakeCanopy {
    answer: Answer,
    held: bool,
    release: Arc<tokio::sync::Semaphore>,
    pub seen: Arc<Mutex<Vec<String>>>,
    pub connects: AtomicUsize,
    pub renewals: Arc<AtomicUsize>,
}

impl FakeCanopy {
    pub fn answering(
        answer: impl Fn(&str) -> Result<(u16, Vec<u8>), String> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            answer: Arc::new(answer),
            held: false,
            release: Arc::new(tokio::sync::Semaphore::new(0)),
            seen: Arc::default(),
            connects: AtomicUsize::new(0),
            renewals: Arc::default(),
        })
    }

    /// One whose every request waits until [`Self::release`] lets it through.
    pub fn holding(
        answer: impl Fn(&str) -> Result<(u16, Vec<u8>), String> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            answer: Arc::new(answer),
            held: true,
            release: Arc::new(tokio::sync::Semaphore::new(0)),
            seen: Arc::default(),
            connects: AtomicUsize::new(0),
            renewals: Arc::default(),
        })
    }

    pub fn release(&self) {
        self.release.add_permits(1);
    }

    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().clone()
    }
}

struct FakeUpstream {
    answer: Answer,
    held: bool,
    release: Arc<tokio::sync::Semaphore>,
    seen: Arc<Mutex<Vec<String>>>,
    renewals: Arc<AtomicUsize>,
}

#[derive(Debug)]
struct NoAnswer(String);

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoAnswer {}

#[bestool_canopy::async_trait]
impl Upstream for FakeUpstream {
    async fn call(&self, request: CanopyRequest) -> Result<CanopyResponse, Error> {
        let path = request.uri().path().to_owned();
        self.seen.lock().push(path.clone());
        if self.held {
            self.release.acquire().await.unwrap().forget();
        }
        let (status, body) = (self.answer)(&path).map_err(|e| Error::transport(NoAnswer(e)))?;
        Ok(http::Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Bytes::from(body))
            .unwrap())
    }

    async fn renew(&self) -> Result<(), String> {
        self.renewals.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[bestool_canopy::async_trait]
impl Connector for FakeCanopy {
    async fn connect(&self, _registration: &Registration) -> Result<Arc<dyn Upstream>, String> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeUpstream {
            answer: Arc::clone(&self.answer),
            held: self.held,
            release: Arc::clone(&self.release),
            seen: Arc::clone(&self.seen),
            renewals: Arc::clone(&self.renewals),
        }))
    }
}

/// The body of a status report's answer that holds nothing.
pub const EMPTY_STATUS: &str = r#"{"backup_now":[],"check_severities":{},"names":{"certificates":[],"domains":[],"may_manage_dns":false,"may_manage_tls":false,"paused":false,"registered_names":[]},"tags":{}}"#;

/// An enrolment exchange that answers each enrolment with the next of the
/// outcomes it was given, or never answers once they run out.
#[derive(Default)]
pub struct FakeEnroller {
    outcomes: Mutex<VecDeque<Result<Registration, CanopyError>>>,
    pub tickets: Mutex<Vec<String>>,
}

impl FakeEnroller {
    pub fn answering(
        outcomes: impl IntoIterator<Item = Result<Registration, CanopyError>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            outcomes: Mutex::new(outcomes.into_iter().collect()),
            tickets: Mutex::default(),
        })
    }
}

#[bestool_canopy::async_trait]
impl Enroller for FakeEnroller {
    async fn enrol(
        &self,
        ticket: &str,
        _passphrase: SecretString,
    ) -> Result<Registration, CanopyError> {
        self.tickets.lock().push(ticket.to_owned());
        let next = self.outcomes.lock().pop_front();
        match next {
            Some(outcome) => outcome,
            None => std::future::pending().await,
        }
    }
}
